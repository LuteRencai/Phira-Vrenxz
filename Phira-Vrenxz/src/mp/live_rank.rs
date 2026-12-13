//! 多人对局「实时排名」面板。
//!
//! 数据来源分三层：
//! 1. 自己：游玩场景每帧回调 `frame(judge)`，直接取本局 Judge 的实时分数；
//! 2. 别人已交卷：服务端 `Message::Played` 广播（谁打完谁上榜），由 mp-client 记录；
//! 3. 别人进行中：只有 live 房间（房里有观战者）才有判定事件流，此时按事件估算分数，
//!    普通房间里拿不到（协议不广播），显示为「游玩中」。
//!
//! 面板只在游玩界面存在：`frame()` 每帧刷新时间戳，场景不在画面上时超时自动隐去。

use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use macroquad::prelude::*;
use phira_mp_client::Client;
use prpr::{
    ext::{semi_black, semi_white, RectExt},
    judge::Judge,
    ui::Ui,
};

use crate::mp::L10N_LOCAL;

/// 主题色（与 MP 界面一致的青色）
const ACCENT: Color = Color::new(0.49, 0.85, 0.88, 1.);

/// 面板宽度（UI 坐标，屏幕横向为 -1..1）
const PANEL_W: f32 = 0.62;
const ROW_H: f32 = 0.062;
const HEAD_H: f32 = 0.052;
const PAD: f32 = 0.022;

struct LiveRank {
    client: Arc<Client>,
    me: i32,
    /// 参与排名的玩家（排除观战者），(id, 名字)
    players: Vec<(i32, String)>,
    total: u32,
    my_score: u32,
    my_acc: f64,
    last_frame: Instant,
    started: Instant,
}

static LIVE: Mutex<Option<LiveRank>> = Mutex::new(None);

/// 一局开始（进入游玩场景）时登记；没有房间/不在对局时是空操作。
pub fn begin(client: Arc<Client>) {
    let Some(state) = client.blocking_state() else {
        return;
    };
    let me = client.me().map(|it| it.id).unwrap_or_default();
    let mut players: Vec<(i32, String)> = state
        .users
        .values()
        .filter(|it| !it.monitor)
        .map(|it| (it.id, it.name.clone()))
        .collect();
    players.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    let now = Instant::now();
    *LIVE.lock().unwrap() = Some(LiveRank {
        client,
        me,
        players,
        total: 0,
        my_score: 0,
        my_acc: 1.,
        last_frame: now,
        started: now,
    });
}

/// 一局结束（交卷/退出）时清场。
pub fn end() {
    let mut guard = LIVE.lock().unwrap();
    if guard.is_some() {
        *guard = None;
    }
}

/// 游玩场景每帧回调：刷新自己的实时分数。
pub fn frame(judge: &Judge) {
    let mut guard = LIVE.lock().unwrap();
    let Some(live) = guard.as_mut() else {
        return;
    };
    live.total = judge.notes.iter().map(|it| it.0.len() as u32).sum();
    live.my_score = if live.total == 0 { 0 } else { judge.score() };
    live.my_acc = judge.accuracy();
    live.last_frame = Instant::now();
}

struct Row {
    name: String,
    score: Option<u32>,
    is_me: bool,
    estimated: bool,
    full_combo: bool,
}

/// 用判定事件流估算分数（服务端会把所有人的判定实时转发过来）。
///
/// 判定事件里 Hold 长条会先发一条 `HoldPerfect/HoldGood`（按下），结束时再发一条
/// `Perfect/Good`（结算），真正计分的是后者，所以这里跳过 Hold* 前缀事件。
fn estimate_events(events: &[phira_mp_common::JudgeEvent], total: u32) -> Option<(u32, bool)> {
    if events.is_empty() || total == 0 {
        return None;
    }
    use phira_mp_common::Judgement::*;
    let (mut perfect, mut good) = (0u32, 0u32);
    let (mut combo, mut max_combo) = (0u32, 0u32);
    for e in events {
        match e.judgement {
            HoldPerfect | HoldGood => continue,
            Perfect => {
                perfect += 1;
                combo += 1;
            }
            Good => {
                good += 1;
                combo += 1;
            }
            Bad | Miss => {
                combo = 0;
            }
        }
        max_combo = max_combo.max(combo);
    }
    let acc = ((perfect as f64 + good as f64 * 0.65) / total as f64).clamp(0., 1.);
    let combo_part = max_combo.min(total) as f64 / total as f64 * 0.1;
    let score = ((0.9 * acc + combo_part) * 1_000_000.).round() as u32;
    Some((score.min(1_000_000), false))
}

pub fn render(ui: &mut Ui) {
    let mut guard = LIVE.lock().unwrap();
    let Some(live) = guard.as_mut() else {
        return;
    };
    // 游玩场景已经不在画面上（结算/退房/暂停到别的页面）就不再画
    if live.last_frame.elapsed().as_secs_f32() > 0.6 {
        return;
    }
    if live.players.len() < 2 {
        return;
    }

    let played = live.client.blocking_played_scores();
    let mut rows: Vec<Row> = Vec::with_capacity(live.players.len());
    for (id, name) in &live.players {
        if *id == live.me {
            rows.push(Row {
                name: name.clone(),
                score: Some(live.my_score),
                is_me: true,
                estimated: false,
                full_combo: false,
            });
            continue;
        }
        if let Some(p) = played.get(id) {
            rows.push(Row {
                name: name.clone(),
                score: Some(p.score),
                is_me: false,
                estimated: false,
                full_combo: p.full_combo,
            });
            continue;
        }
        let ev = live.client.live_player(*id);
        let estimate = ev
            .judge_events
            .try_lock()
            .ok()
            .and_then(|events| estimate_events(&events, live.total));
        rows.push(Row {
            name: name.clone(),
            score: estimate.map(|it| it.0),
            is_me: false,
            estimated: estimate.is_some(),
            full_combo: false,
        });
    }
    // 有分的按分数降序，没分的（游玩中）排后面按名字
    rows.sort_by(|a, b| match (a.score, b.score) {
        (Some(x), Some(y)) => y.cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });

    let top = ui.top;
    let fade = (live.started.elapsed().as_secs_f32() / 0.35).clamp(0., 1.);
    let n = rows.len() as f32;
    let h = HEAD_H + n * ROW_H + PAD * 2.;
    let x = -1. + 0.03;
    let y = -top + 0.03;

    let panel = Rect::new(x, y, PANEL_W, h);
    ui.fill_path(&panel.rounded(0.02), semi_black(0.42 * fade));

    let cx = x + PAD;
    let cw = PANEL_W - PAD * 2.;
    ui.text(mtl!("live-rank-title"))
        .pos(cx, y + PAD + HEAD_H * 0.45)
        .anchor(0., 0.5)
        .no_baseline()
        .size(0.24)
        .color(semi_white(0.7 * fade))
        .draw();

    for (i, row) in rows.iter().enumerate() {
        let ry = y + PAD + HEAD_H + i as f32 * ROW_H;
        let r = Rect::new(cx, ry, cw, ROW_H - 0.006);
        if row.is_me {
            ui.fill_path(&r.rounded(0.012), Color { a: 0.26 * fade, ..ACCENT });
        }
        let cy = r.center().y;
        ui.text(format!("{}", i + 1))
            .pos(r.x + 0.022, cy)
            .anchor(0., 0.5)
            .no_baseline()
            .size(0.22)
            .color(semi_white(if row.is_me { 0.95 } else { 0.6 } * fade))
            .draw();
        let name_color = if row.is_me {
            Color { a: 0.95 * fade, ..semi_white(1.) }
        } else {
            semi_white(0.85 * fade)
        };
        ui.text(&row.name)
            .pos(r.x + 0.07, cy)
            .anchor(0., 0.5)
            .no_baseline()
            .max_width(cw * 0.52)
            .size(0.24)
            .color(name_color)
            .draw();
        match row.score {
            Some(score) => {
                let s = if row.full_combo {
                    format!("{score} FC")
                } else {
                    format!("{score}")
                };
                ui.text(s)
                    .pos(r.right() - 0.022, cy)
                    .anchor(1., 0.5)
                    .no_baseline()
                    .size(0.24)
                    .color(if row.estimated {
                        semi_white(0.6 * fade)
                    } else if row.is_me {
                        Color { a: fade, ..ACCENT }
                    } else {
                        semi_white(0.95 * fade)
                    })
                    .draw();
            }
            None => {
                ui.text(mtl!("live-rank-playing"))
                    .pos(r.right() - 0.022, cy)
                    .anchor(1., 0.5)
                    .no_baseline()
                    .size(0.21)
                    .color(semi_white(0.45 * fade))
                    .draw();
            }
        }
    }
}
