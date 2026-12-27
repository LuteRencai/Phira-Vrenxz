//! FNF 谱面解析：兼容 vanilla / Psych Engine 的旧版 `song.notes` 结构，以及 FNF v1 源码里的新版
//! `notes: { difficulty: [{t,d,l,k}] }` 结构。
//!
//! 旧版敌我规则照抄官方 `FNFLegacyImporter.hx`：
//! - `mustHitSection == true`：noteData 0..3 是玩家（BF），4..7 是对手（Dad）
//! - `mustHitSection == false`：0..3 是对手，4..7 是玩家（也就是要翻转）
//! - noteData < 0 是 Psych 的事件占位音符，直接丢掉；> 7 的取 `% 8`

use anyhow::{bail, Result};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Opponent,
    Player,
}

#[derive(Clone, Debug)]
pub struct FnfNote {
    /// 毫秒
    pub time: f32,
    /// 0=左 1=下 2=上 3=右（在自己的 4K 轨内）
    pub lane: u8,
    pub side: Side,
    /// 长条长度（毫秒），0 表示单点
    pub hold: f32,
    /// 音符类型："" / "alt" / "Hurt Note" 等
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct FnfEvent {
    pub time: f32,
    pub name: String,
    pub v1: Value,
    pub v2: Value,
}

#[derive(Clone, Debug)]
pub struct FnfChart {
    pub difficulty: String,
    pub song_name: String,
    pub bpm: f32,
    /// 滚动速度倍率（FNF 的 song.speed）
    pub speed: f32,
    pub player1: String,
    pub player2: String,
    pub gf: String,
    pub stage: String,
    pub notes: Vec<FnfNote>,
    pub events: Vec<FnfEvent>,
    /// 谱面最后一个音符/长条结束的时间（毫秒）
    pub end_time: f32,
}

impl Default for FnfChart {
    fn default() -> Self {
        Self {
            difficulty: "normal".into(),
            song_name: String::new(),
            bpm: 100.,
            speed: 2.,
            player1: "bf".into(),
            player2: "dad".into(),
            gf: "gf".into(),
            stage: "stage".into(),
            notes: Vec::new(),
            events: Vec::new(),
            end_time: 0.,
        }
    }
}

fn f(v: &Value) -> f32 {
    v.as_f64().map(|it| it as f32).unwrap_or(0.)
}
fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|it| it.as_str()).map(|it| it.to_string())
}
fn bool_of(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(|it| it.as_bool()).unwrap_or(default)
}

/// 解析一个谱面 JSON 文本，返回其中所有难度（旧版多难度数组会返回 3 个）。
pub fn parse_chart_json(text: &str, difficulty_hint: &str) -> Result<Vec<FnfChart>> {
    let root: Value = serde_json::from_str(text)?;
    if let Some(song) = root.get("song").filter(|it| it.is_object()) {
        return parse_legacy(song, difficulty_hint);
    }
    if root.get("notes").map(|it| it.is_object()).unwrap_or(false) {
        return Ok(vec![parse_v2(&root, difficulty_hint)]);
    }
    bail!("不是 FNF 谱面（缺少 song.notes / notes）")
}

fn parse_legacy(song: &Value, hint: &str) -> Result<Vec<FnfChart>> {
    let bpm0 = song.get("bpm").map(f).filter(|it| *it > 0.).unwrap_or(100.);
    let player1 = s(song, "player1").unwrap_or_else(|| "bf".into());
    let player2 = s(song, "player2").unwrap_or_else(|| "dad".into());
    let gf = s(song, "gfVersion").or_else(|| s(song, "gf")).unwrap_or_else(|| "gf".into());
    let stage = s(song, "stage").or_else(|| s(song, "stageDefault")).unwrap_or_else(|| "stage".into());
    let title = s(song, "song").unwrap_or_default();
    let speed_val = song.get("speed");
    let speed_for = |diff: &str| -> f32 {
        match speed_val {
            Some(v) if v.is_object() => v.get(diff).map(f).filter(|it| *it > 0.).unwrap_or(2.),
            Some(v) => {
                let x = f(v);
                if x > 0. { x } else { 2. }
            }
            None => 2.,
        }
    };
    let events = parse_events(song.get("events"));

    let notes = song.get("notes");
    let make = |diff: &str, sections: &Value, speed: f32| -> FnfChart {
        let mut c = FnfChart {
            difficulty: diff.to_string(),
            song_name: title.clone(),
            bpm: bpm0,
            speed,
            player1: player1.clone(),
            player2: player2.clone(),
            gf: gf.clone(),
            stage: stage.clone(),
            notes: Vec::new(),
            events: events.clone(),
            end_time: 0.,
        };
        if let Some(arr) = sections.as_array() {
            for sec in arr {
                let must_hit = bool_of(sec, "mustHitSection", false);
                let gf_section = bool_of(sec, "gfSection", false);
                let cur_bpm = if bool_of(sec, "changeBPM", false) {
                    let b = sec.get("bpm").map(f).unwrap_or(bpm0);
                    if b > 0. { b } else { bpm0 }
                } else {
                    bpm0
                };
                c.bpm = cur_bpm;
                if let Some(list) = sec.get("sectionNotes").and_then(|it| it.as_array()) {
                    for n in list {
                        let Some(arr) = n.as_array() else { continue };
                        let time = arr.first().map(f).unwrap_or(0.);
                        let data = arr.get(1).and_then(|it| it.as_f64()).unwrap_or(-1.) as i64;
                        if data < 0 {
                            continue; // Psych 事件音符
                        }
                        let mut raw = (data % 8) as u8;
                        let mut hold = arr.get(2).map(f).unwrap_or(0.);
                        // 有些引擎允许负数长条（只表示时长），取绝对值
                        hold = hold.max(0.);
                        let mut kind = String::new();
                        if let Some(t) = arr.get(3) {
                            if let Some(st) = t.as_str() {
                                kind = st.to_string();
                            } else if t.as_bool() == Some(true) {
                                kind = "alt".into();
                            }
                        }
                        let player_side = if must_hit { raw < 4 } else { raw >= 4 };
                        if raw >= 4 {
                            raw -= 4;
                        }
                        let side = if gf_section {
                            Side::Opponent
                        } else if player_side {
                            Side::Player
                        } else {
                            Side::Opponent
                        };
                        c.notes.push(FnfNote {
                            time,
                            lane: raw,
                            side,
                            hold,
                            kind,
                        });
                        c.end_time = c.end_time.max(time + hold);
                    }
                }
            }
        }
        c.notes.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
        c
    };

    match notes {
        Some(Value::Array(arr)) => Ok(vec![make(hint, &Value::Array(arr.clone()), speed_for(hint))]),
        Some(Value::Object(map)) => {
            let order = ["easy", "normal", "hard"];
            let mut out = Vec::new();
            for d in order {
                if let Some(sec) = map.get(d).filter(|it| it.is_array()) {
                    out.push(make(d, sec, speed_for(d)));
                }
            }
            if out.is_empty() {
                for (d, sec) in map {
                    if sec.is_array() {
                        out.push(make(d, sec, speed_for(d)));
                    }
                }
            }
            if out.is_empty() {
                bail!("song.notes 为空");
            }
            Ok(out)
        }
        _ => bail!("song.notes 缺失"),
    }
}

fn parse_events(v: Option<&Value>) -> Vec<FnfEvent> {
    let mut out = Vec::new();
    let Some(arr) = v.and_then(|it| it.as_array()) else { return out };
    for ev in arr {
        let Some(pair) = ev.as_array() else { continue };
        let time = pair.first().map(f).unwrap_or(0.);
        // Psych: [time, [[name, v1, v2], ...]]
        if let Some(sub) = pair.get(1).and_then(|it| it.as_array()) {
            for e in sub {
                if let Some(ea) = e.as_array() {
                    out.push(FnfEvent {
                        time,
                        name: ea.first().and_then(|x| x.as_str()).unwrap_or("").to_string(),
                        v1: ea.get(1).cloned().unwrap_or(Value::Null),
                        v2: ea.get(2).cloned().unwrap_or(Value::Null),
                    });
                }
            }
        } else if let Some(name) = pair.get(1).and_then(|it| it.as_str()) {
            // FNF v1: [time, "EventName", value, value2]
            out.push(FnfEvent {
                time,
                name: name.to_string(),
                v1: pair.get(2).cloned().unwrap_or(Value::Null),
                v2: pair.get(3).cloned().unwrap_or(Value::Null),
            });
        }
    }
    out
}

/// FNF v1（新版）谱面结构：`notes: { difficulty: [{ t, d, l, k }] }`。
/// `d` 0..3 是对手（Dad），4..7 是玩家（BF）。
fn parse_v2(root: &Value, hint: &str) -> FnfChart {
    let mut c = FnfChart {
        difficulty: hint.to_string(),
        ..Default::default()
    };
    // speed: { difficulty: n } 或直接数字
    if let Some(sp) = root.get("scrollSpeed") {
        c.speed = match sp {
            Value::Object(map) => map
                .get(hint)
                .or_else(|| map.values().next())
                .map(f)
                .filter(|it| *it > 0.)
                .unwrap_or(2.),
            v => {
                let x = f(v);
                if x > 0. { x } else { 2. }
            }
        };
    }
    c.events = parse_events(root.get("events"));
    let notes_obj = root.get("notes");
    let Some(map) = notes_obj.and_then(|it| it.as_object()) else { return c };
    let arr = map
        .get(hint)
        .or_else(|| map.get("normal"))
        .or_else(|| map.values().next())
        .and_then(|it| it.as_array());
    let Some(arr) = arr else { return c };
    for n in arr {
        let (Some(t), Some(d)) = (n.get("t").or_else(|| n.get("time")).map(f), n.get("d").or_else(|| n.get("data")).and_then(|it| it.as_f64())) else {
            continue;
        };
        let data = d as i64;
        if data < 0 {
            continue;
        }
        let raw = (data % 8) as u8;
        let hold = n.get("l").or_else(|| n.get("length")).map(f).unwrap_or(0.).max(0.);
        let kind = n.get("k").or_else(|| n.get("kind")).and_then(|it| it.as_str()).unwrap_or("").to_string();
        let (side, lane) = if raw < 4 {
            (Side::Opponent, raw)
        } else {
            (Side::Player, raw - 4)
        };
        c.notes.push(FnfNote { time: t, lane, side, hold, kind });
        c.end_time = c.end_time.max(t + hold);
    }
    c.notes.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    c
}

/// 新版元数据（`<song>-metadata.json` / `metadata.json`）补全歌名 / BPM / 角色 / 舞台。
pub fn apply_metadata(chart: &mut FnfChart, meta: &Value) {
    let source = meta.get("songData").unwrap_or(meta);
    if let Some(n) = source.get("songName").and_then(|it| it.as_str()) {
        if !n.is_empty() {
            chart.song_name = n.to_string();
        }
    }
    if let Some(tc) = source.get("timeChanges").and_then(|it| it.as_array()) {
        if let Some(bpm) = tc.first().and_then(|it| it.get("bpm")).map(f) {
            if bpm > 0. {
                chart.bpm = bpm;
            }
        }
    }
    if let Some(pd) = source.get("playData") {
        if let Some(st) = pd.get("stage").and_then(|it| it.as_str()) {
            chart.stage = st.to_string();
        }
        if let Some(ch) = pd.get("characters") {
            if let Some(x) = ch.get("player").and_then(|it| it.as_str()) {
                chart.player1 = x.to_string();
            }
            if let Some(x) = ch.get("opponent").and_then(|it| it.as_str()) {
                chart.player2 = x.to_string();
            }
            if let Some(x) = ch.get("girlfriend").and_then(|it| it.as_str()) {
                chart.gf = x.to_string();
            }
        }
    }
    if let Some(off) = source.get("offsets") {
        // 音频偏移：只取 instrumental，单位毫秒
        if let Some(v) = off.get("instrumental").map(f) {
            let _ = v;
        }
    }
}

/// 难度按钮上的展示名
pub fn difficulty_label(d: &str) -> String {
    match d {
        "easy" => "EASY".into(),
        "normal" => "NORMAL".into(),
        "hard" => "HARD".into(),
        "erect" => "ERECT".into(),
        "nightmare" => "NIGHTMARE".into(),
        other => other.to_uppercase(),
    }
}

/// 从难度文件名里猜难度名（`song-hard.json` → hard）
pub fn difficulty_from_filename(name: &str) -> String {
    let stem = name.trim_end_matches(".json").to_lowercase();
    for d in ["easy", "normal", "hard", "erect", "nightmare"] {
        if stem.ends_with(&format!("-{d}")) || stem == d {
            return d.to_string();
        }
    }
    if stem.contains("hard") {
        return "hard".into();
    }
    if stem.contains("easy") {
        return "easy".into();
    }
    "normal".into()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_must_hit_flip_and_holds() {
        // 官方 FNFLegacyImporter 规则：
        // 第 1 节 mustHitSection=true：data 0 给玩家左，data 4 给对手左
        // 第 2 节 mustHitSection=false：data 0 给对手左，data 4 给玩家左
        let json = r#"{
            "song": {
                "song": "Test", "bpm": 120, "speed": 2.5,
                "player1": "bf", "player2": "dad", "gfVersion": "gf", "stage": "stage",
                "notes": [
                    {"sectionNotes": [[1000, 0, 0], [1200, 4, 300, "alt"], [1300, -1, 0]], "mustHitSection": true},
                    {"sectionNotes": [[2000, 0, 0], [2200, 4, 0], [2300, 2, 250], [2400, 9, 0]], "mustHitSection": false, "changeBPM": true, "bpm": 140}
                ],
                "events": [[500, [["Hey!", "bf", "1"]]]]
            }
        }"#;
        let charts = parse_chart_json(json, "normal").unwrap();
        assert_eq!(charts.len(), 1);
        let c = &charts[0];
        assert_eq!(c.bpm, 140.);
        assert_eq!(c.speed, 2.5);
        assert_eq!(c.notes.len(), 6); // -1 事件音符被丢弃
        let find = |t: f32| c.notes.iter().find(|n| n.time == t).unwrap();
        assert_eq!(find(1000.).side, Side::Player);
        assert_eq!(find(1000.).lane, 0);
        assert_eq!(find(1200.).side, Side::Opponent);
        assert_eq!(find(1200.).lane, 0);
        assert_eq!(find(1200.).hold, 300.);
        assert_eq!(find(1200.).kind, "alt");
        assert_eq!(find(2000.).side, Side::Opponent);
        assert_eq!(find(2000.).lane, 0);
        assert_eq!(find(2200.).side, Side::Player);
        assert_eq!(find(2200.).lane, 0);
        assert_eq!(find(2300.).side, Side::Opponent);
        assert_eq!(find(2300.).lane, 2);
        assert_eq!(find(2400.).side, Side::Opponent);
        assert_eq!(find(2400.).lane, 1); // 9 % 8 = 1
        assert_eq!(c.events.len(), 1);
        assert_eq!(c.events[0].name, "Hey!");
        assert_eq!(c.end_time, 2550.);
    }

    #[test]
    fn legacy_multi_difficulty_array() {
        let json = r#"{"song": {"song": "Multi", "bpm": 150, "speed": {"easy": 1.5, "hard": 2.8}, "notes": {"easy": [{"sectionNotes": [[0, 0, 0]], "mustHitSection": true}], "hard": [{"sectionNotes": [[0, 4, 0]], "mustHitSection": true}]}}}"#;
        let charts = parse_chart_json(json, "normal").unwrap();
        assert_eq!(charts.len(), 2);
        assert_eq!(charts[0].difficulty, "easy");
        assert_eq!(charts[0].speed, 1.5);
        assert_eq!(charts[0].notes[0].side, Side::Player);
        assert_eq!(charts[1].difficulty, "hard");
        assert_eq!(charts[1].speed, 2.8);
        assert_eq!(charts[1].notes[0].side, Side::Opponent);
    }

    #[test]
    fn v2_notes_map() {
        let json = r#"{"version": "1.0.0", "scrollSpeed": {"normal": 2.2}, "notes": {"normal": [{"t": 100, "d": 1, "l": 0}, {"t": 200, "d": 5, "l": 400, "k": "alt"}]}}"#;
        let charts = parse_chart_json(json, "normal").unwrap();
        let c = &charts[0];
        assert_eq!(c.notes.len(), 2);
        assert_eq!(c.notes[0].side, Side::Opponent);
        assert_eq!(c.notes[0].lane, 1);
        assert_eq!(c.notes[1].side, Side::Player);
        assert_eq!(c.notes[1].lane, 1);
        assert_eq!(c.notes[1].hold, 400.);
        assert_eq!(c.notes[1].kind, "alt");
        assert_eq!(c.end_time, 600.);
    }
}
